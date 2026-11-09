# Native rind migration qualification

The active archive cryptography and TLS integration now use native rind APIs,
with the exceptions described below. Existing archive and Vault formats remain
unchanged. Both-way interoperability with the published CLI 0.6.0 passed.

The Wasm compilation fix was submitted as
[rind PR #543](https://github.com/moq-dev/rind/pull/543). The migration uses rind
0.3.3 from `https://github.com/bsutton/rind.git`, pinned to
`eb78013f16aefc1f3c6511144c33356f41dfd015` in all four Cargo workspaces.
The PR is ready for review; it has not been merged. Registry publication of
reVault must wait for a published rind release containing the fix, followed by
qualification of that release and removal of the temporary patches.

## Implementation

- Native rind provides ChaCha20-Poly1305, HMAC, HKDF, X25519, and Ed25519.
  `wipe` is enabled, and CPU admission checks precede cryptographic operations.
- Archive SHA-256 retains RustCrypto with `zeroize`: rind explicitly excludes
  digest contexts from its wiping guarantee. This preserves wiping for buffered
  content keys and plaintext. Argon2, ML-DSA, and persisted ML-KEM also retain
  their existing implementations.
- TLS uses explicit rind-rustls providers. A private native port of
  rustls-acme 0.15.4 preserves account keys, JWS encoding, cache names, and
  renewal behavior. Its original MIT/Apache licenses and provenance ship in
  the key-server package. Certificate signing uses rind-rcgen.
- Active production dependency graphs contain neither ring nor aws-lc.
  Independent ring/RustCrypto development dependencies verify compatibility.
  Frozen historical sources and their dependency declarations remain unchanged.
- Active Rust builds and CI use 1.95.0. Frozen exporters retain their Rust 1.88
  declarations and strict Clippy gate. Small active-code lint fixes preserve
  arithmetic and recovery behavior under the new compiler.

## Clean release builds

Both sides used Rust 1.95.0, prefetched dependencies, separate empty target
directories, and the same command:

```text
cargo +1.95.0 build -p revault_cli -p revault_key_server --bins --release --locked
```

| Build | Before | After |
| --- | ---: | ---: |
| Run 1 | 106.81 s | 107.61 s |
| Run 2 | 116.79 s | 103.02 s |
| Arithmetic mean | 111.80 s | 105.32 s |

The observed mean is 5.8% lower. Two samples and different host load do not
establish a causal compile-time improvement. Baseline load was high and
variable; the candidate started at a lower load. Raw `/usr/bin/time -v` output
is retained under [baseline](raw/baseline/) and [candidate](raw/candidate/).

Stripped executable sizes increased:

| Executable | Before | After | Change |
| --- | ---: | ---: | ---: |
| `lockbox` | 18,729,512 B | 19,738,024 B | +5.4% |
| `revault_key_server` | 8,463,064 B | 9,418,552 B | +11.3% |

Original and stripped files are distinguished in the
[size/hash record](raw/candidate/post-binary-sizes.txt). Binaries are retained
locally under `rust/target/rind-evidence/`, not committed as documentation.

## Encrypted archive timings

These measure complete archive writes and stream reads, including hashing,
compression where selected, and I/O. They are not isolated cipher timings.
The existing unchanged `protection_gate` benchmark uses a synthetic fixed key,
a deterministic pattern corpus, warm OS cache, and no password KDF.

Each case ran ten alternating ABBA/BAAB groups. Each child ran six samples;
sample zero was discarded, leaving 100 measured samples per implementation per
case. Reads used identical immutable pre-migration fixtures. Writes independently
reopened the persisted archive and compared every byte outside the write timer;
reads compared every returned byte inside their timer. Builds and other agent
tests did not overlap these measurements.

Times below are pooled medians. The change and 95% bootstrap interval use the
median of paired ratios, resampling whole groups, so the change need not equal
the ratio of the two displayed pooled medians. Negative changes mean faster.

| Payload | Compression | Operation | Before (ms) | After (ms) | Paired change | 95% interval |
| --- | --- | --- | ---: | ---: | ---: | --- |
| 1 MiB | Off | Write | 107.510 | 106.364 | +0.53% | −2.32% to +6.27% |
| 1 MiB | Off | Read total | 1.466 | 1.213 | −16.32% | −18.84% to −11.96% |
| 1 MiB | On | Write | 18.331 | 18.493 | +2.38% | +0.01% to +3.58% |
| 1 MiB | On | Read total | 1.477 | 1.461 | −0.97% | −2.45% to +1.99% |
| 16 MiB | Off | Write | 119.402 | 114.503 | +0.15% | −9.83% to +11.15% |
| 16 MiB | Off | Read total | 28.960 | 25.410 | −12.12% | −12.90% to −10.39% |
| 16 MiB | On | Write | 113.913 | 113.612 | +1.84% | −4.93% to +6.43% |
| 16 MiB | On | Read total | 9.054 | 9.529 | +11.01% | −8.32% to +33.91% |

Uncompressed reads improved on this host. Most write comparisons were
inconclusive; the small 1 MiB compressed-write regression should not be omitted.
The 16 MiB compressed-read interval spans both directions. These observations
do not establish performance on other hardware or less-compressible inputs.

The host was an AMD Ryzen 7 3700X, eight cores/16 threads, with AES, AVX2,
and SHA-NI. Host load and ISA flags are in the
[provenance record](raw/candidate/post-timing-provenance.txt).
[Exact commands](raw/candidate/post-benchmark-commands.txt),
[raw paired samples and summaries](raw/paired/), and the initial unpaired
[baseline samples](raw/baseline/) are retained. The final comparison uses the
paired runs rather than comparing candidate samples with the earlier unpaired
samples taken under different load.

## Validation

Validation progressed from the initial rind 0.3.2 implementation to the exact
fixed-fork pin. The full early suites and final focused checks are distinguished
here; they are not presented as one full-suite run against the final revision.

| Scope | Result |
| --- | --- |
| Initial migration: full default lockbox package | 431 passed, 6 ignored |
| After SHA wiping correction: external-source integration/docs | 15 + 10 passed |
| After SHA wiping correction: full Vault package | 83 passed |
| After SHA wiping correction: key server/publish protocol | 101 passed, 10 ignored |
| Selected loopback failover/store/CLI publishing tests | 2 + 1 + 2 passed |
| ACME old account-key, JWS, CSR and certificate compatibility | 2 passed |
| Final fork: native crypto, key crypto, hybrid key wrap | 3 + 2 + 1 passed |
| Final fork: CLI password profiles/security release | 2 + 4 passed |
| Final fork: published CLI 0.6.0 both-way archive/Vault compatibility | 1 passed |
| Final fork: CLI exchange/native HTTPS | 3 + 1 passed |
| Recovery after lint rewrite | 1 passed |
| Active strict Clippy / frozen exporter strict Clippy | Passed on 1.95 / 1.88 |
| Native bindings all-target check | Passed |
| Actual Wasm release bundle, without extra Rust flags | Passed |
| Existing Wasm hosted-operation and password archive lifecycle tests | Both named cases passed under Node 22.23.4 |

Sandbox-only socket/D-Bus failures were rerun with the necessary local
permissions and passed. Those diagnostics are retained alongside passing logs.
The first Node `--test` invocation reported only a file wrapper; it is not used
as lifecycle proof. Direct execution of the existing test file produced
[both named passing cases](raw/validation/wasm-password-lifecycle-direct.log).

The published CLI baseline archive's verified SHA-256 was
`837d88b9c86e5856c3e84465ffd2d749649a70a9b6255e45688d13187662dc9a`.
The compatibility test's baseline-version assertions were not weakened.

The upstream patch passed its complete pinned-Nix `just ci` gate, including
718 tests (10 skipped), 18 wipe tests, doctests, MSRV/cross checks, constant-time
instruction scans, and repository lints. Its
[command/status record](raw/upstream/validation-summary.txt) distinguishes this
summary from raw output retained in the agent session. All four upstream Wasm
release builds passed; Rust 1.95 also passed native/Wasm qualification.

The final rind fork additionally passed actual release-library builds with
`wipe` on 14 native targets: both Linux architectures, both macOS architectures,
four Windows targets, both Android targets, iOS device and both simulators, and
s390x. [Target list and raw logs](raw/platforms/README.txt) are retained.
These are library code-generation checks, not linked application or device
runtime qualification.

## Reproducing the measured source

The clean baseline is commit
`f8e42595715593808290e02d294234d87c485b4b`. The candidate's measured implementation
is captured in `raw/measured-source.patch` against that base, before final
formatting. Apply this zero-context patch with `git apply --unidiff-zero` in a
checkout of the baseline. The source/lock records include the previously untracked native
crypto and ACME source files. Formatting is performed only after validation,
immediately before the local commit. No reVault release or deployment is part
of this work.
