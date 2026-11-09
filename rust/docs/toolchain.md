# Rust toolchain policy

MSRV means Minimum Supported Rust Version: the oldest Rust compiler version this workspace is expected to build with.

The active project and public Rust API MSRV is 1.95. This applies to:

- `revault_lockbox_api`
- `revault_vault_api`
- `bindings/rust` (the published `revault-api` crate)
- The CLI, key server, current migration coordinator, native/Wasm bindings,
  publish protocol, and development tooling

The native rind migration requires Rust 1.90 or newer. Development and CI pin
Rust 1.95.0, also used for both sides of the migration's build and encryption
measurements. Source consumers of the active crates therefore need Rust 1.95;
users of prebuilt CLI and binding binaries do not need a Rust installation.

The migration temporarily pins rind 0.3.3 to fork revision
`eb78013f16aefc1f3c6511144c33356f41dfd015`, which fixes WebAssembly compilation
in [upstream PR #543](https://github.com/moq-dev/rind/pull/543). The main,
standalone Rust binding, conformance, and fuzz workspaces carry the same pin.
Registry publication must wait for a published rind release containing the fix;
then replace the temporary patches and validate the published dependency.

Archive SHA-256 retains RustCrypto's zeroizing digest contexts: rind's `wipe`
feature does not cover digest contexts. Native rind supplies the supported AEAD,
HMAC, HKDF, X25519, and Ed25519 operations. Argon2, ML-DSA, and the persisted
ML-KEM implementation also retain their existing backends.

Frozen historical exporters/readers, `revault_migration_format`, and the
independent `revault_secure_memory` package retain their existing Rust 1.88
declarations. Do not rewrite their manifests or dependency graphs merely to
match the active toolchain. Historical benchmark reports retain the compiler
versions used for those measurements.

Development flow:

- Use the pinned Rust 1.95.0 toolchain when developing locally.
- Install Rust 1.88.0 with its Clippy component for the frozen-exporter gate:
  `rustup toolchain install 1.88.0 --profile minimal --component clippy`.
- Run `revault-tool dev check-required` before merging substantial Rust changes.
- Run `revault-tool dev run-network-tests` when changing publish, topology,
  replication, networking, or key-server behavior.
- Treat an API MSRV increase as an intentional compatibility change. Update the
  affected manifests, this document, CI, and release notes together.

CI flow:

- GitHub Actions verifies the public APIs and complete workspace on Rust 1.95,
  and also exercises the workspace on the latest stable Rust.
- Required checks run formatting, clippy, unit tests, integration tests, and the key-server/publish-protocol crates.
- Active packages use Rust 1.95 Clippy with dependency linting disabled. The
  four frozen migration exporters retain a separate strict Rust 1.88 Clippy
  gate (`cargo xtask internal-dev clippy-frozen`), shared by required local checks and CI.
  New compiler lints must not force edits to their historical source.
- The network integration job runs ignored loopback tests, including key-server failover and CLI publish/receive flows.
