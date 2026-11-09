Final forked rind 0.3.3 release-codegen cross-target validation

Source: /home/bsutton/git/revault/.worktrees/rind-upstream/rind
Source commit: eb78013f16aefc1f3c6511144c33356f41dfd015
Source package version: rind 0.3.3
Feature: wipe enabled through the isolated harness's `wipe` feature.
Toolchain: Rust 1.95.0; actual Cargo build (not cargo check).
Compiler: rustc 1.95.0 (59807616e 2026-04-14)
Cargo: cargo 1.95.0 (f2d3ce0bd 2026-03-21)

The isolated manifest is `manifest/Cargo.toml`; its dependency is the exact
forked source path above, constrained to version =0.3.3. Cargo.lock is local
to this harness. Build output is kept under `target/`. One raw log per target
is saved under `logs/release-<target>.log`, with an appended `EXIT=...` line.

The command template, run through the upstream worktree's Quest binary, was:

    env PATH="$PWD/.tmp/bin:$PATH" RUSTUP_HOME=/home/bsutton/.rustup CARGO_HOME="$PWD/.tmp/cargo-home" CARGO_TARGET_DIR=<this-directory>/target .tmp/tools/quest-current gate .tmp/cargo-home/bin/rustup run 1.95.0 cargo build --release --lib --manifest-path <this-directory>/manifest/Cargo.toml --locked --features wipe --target <target>

PASS (optimized release library build with wipe):
- x86_64-unknown-linux-gnu
- aarch64-unknown-linux-gnu
- x86_64-apple-darwin
- aarch64-apple-darwin
- x86_64-pc-windows-msvc
- aarch64-pc-windows-msvc
- x86_64-pc-windows-gnu
- aarch64-pc-windows-gnullvm
- aarch64-linux-android
- x86_64-linux-android
- aarch64-apple-ios
- aarch64-apple-ios-sim
- x86_64-apple-ios
- s390x-unknown-linux-gnu

The first x86_64-pc-windows-gnu attempt stopped because the Rust target
could not find `x86_64-w64-mingw32-dlltool`; its diagnostic is preserved as
`logs/initial-x86_64-pc-windows-gnu-missing-dlltool.log`. A retry passed after
adding a symlink in the upstream worktree's ignored `.tmp/bin` from that name
to the already-installed `/usr/bin/llvm-dlltool-21`. No system files changed.

All commands build only the rind library as an optimized release rlib. They
do not link an application, so no target linker is required (the Windows GNU
target does need the dlltool described above for its dependency). The check-only
published-crate baseline and its logs remain unchanged in the parent evidence
directory.
