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

The active workspaces resolve rind 0.5.0 from crates.io. This includes the
[upstream WebAssembly fix](https://github.com/moq-dev/rind/pull/543).
The earlier fork pin is only part of the historical benchmark evidence.

Format 6 uses rind for ChaCha20-Poly1305, HMAC-SHA-512, X25519 and Ed25519
signing. Verification retains ed25519-dalek's strict checks. RustCrypto provides
zeroizing SHA-256 and SHA-512/256 contexts, Argon2, ML-DSA-87 and ML-KEM-1024.
The TLS and certificate providers are rind-rustls and rind-rcgen.
The active dependency check excludes test-only comparison libraries and frozen
historical exporters. The latter retain their original dependency contracts.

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
  five frozen migration exporters retain a separate strict Rust 1.88 Clippy
  gate (`cargo xtask internal-dev clippy-frozen`), shared by required local checks and CI.
  New compiler lints must not force edits to their historical source.
- The network integration job runs ignored loopback tests, including key-server failover and CLI publish/receive flows.
