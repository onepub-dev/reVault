Baseline evidence for rind native work
Source: f8e42595715593808290e02d294234d87c485b4b (clean branch rind)
Toolchain: explicit cargo +1.95.0 / rustc 1.95.0; pinned rust-toolchain.toml untouched.
Cargo.lock used with --locked. cargo +1.95.0 fetch --locked completed before timed builds.

Build command, run twice with isolated CARGO_TARGET_DIR and TMPDIR:
cargo +1.95.0 build -p revault_cli -p revault_key_server --bins --release --locked
Logs: build1.log, build2.log. Binaries: build1/release/* and build2/release/*.
No sccache/RUSTC_WRAPPER env override was set. Host/load at start and /usr/bin/time -v details are in build logs.

Focused crypto test:
cargo +1.95.0 test -p revault_lockbox_api --lib keys::crypto::tests --locked
Output: crypto-tests.log

Native HTTPS test:
cargo +1.95.0 test -p revault_key_server --test native_https --locked
Output: native-https-test-escalated.log (passing run). Default sandbox run failed at loopback IPv6 bind with EPERM; see native-https-test.log.

Existing benchmark build:
cargo +1.95.0 bench -p revault_lockbox_api --bench protection_gate --no-run --locked
Executable: bench-target/release/deps/protection_gate-a046a195fcfcd678
Source: revault_lockbox_api/benches/protection_gate.rs
Benchmark cases use encrypted mode, pattern corpus, 5 samples; write internally reopens and compares full payload outside its timer. Read uses stream mode and checks every returned byte. Commands by case:
REVAULT_GATE_CASE=encrypted/true/write <exe> write <fixture-root> 1048576 pattern 5
REVAULT_GATE_CASE=encrypted/true/stream <exe> read <fixture-root> 1048576 pattern 5
(and 16777216 for 16 MiB)
No-compression cases use encrypted/false/write and encrypted/false/stream.
Exact raw results are bench-{1m,16m}-{compressed,uncompressed}-{write,read}.csv.
Fixtures are under fixtures/ and are available for post-change interoperability reopening.

Benchmark host load was high and variable (~11.26–13.79, uptime snapshots at run boundaries); raw times should be treated as noisy baseline evidence.
