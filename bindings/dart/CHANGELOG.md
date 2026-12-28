## 0.8.0

- Align the Dart package version with the reVault 0.8.0 native release line.
- Retain the existing Dart API; native CLI browser passkey enrolment and named
  Vault commands are not exposed as new Dart binding methods.

## 0.7.1

- Support protected Profiles across native bindings and skip unnecessary Lockbox unlocks during migration
- Merge alias sorting for vault lockboxes ls into main
- Sort vault lockboxes ls by the first alias for each lockbox
- Merge #368: back up all ordinary Profiles and map restores
- Merge #372: clarify extraction help and destinations
- Align Vault API review with cross-platform Profile PIN
- Expose protected password Lockbox operations in Vault API
- Merge Profile PIN same-account limitations into the cross-platform guide
- Merge #378: support Profile PINs on macOS and Windows
- Clarify security maintenance for historical exporters
- Fix #372: clarify paired CLI arguments and extract destinations
- Clarify Profile PIN same-account limits
- Merge remote-tracking branch 'origin/main'
- Bump log from 0.4.34 to 0.4.35 in /rust (#373)
- Bump ctrlc from 3.5.2 to 3.5.4 in /rust (#374)
- Clarify Profile PIN same-account limits
- Fix #378: bound CLI capture during unattended Profile PIN checks
- Fix #378: support desktop Profile PINs on macOS and Windows
- Document Windows handle lifetimes for Vault platform lint checks
- Explain desktop PIN support and recovery and refresh Profile commands in the manual
- Replace --use-label with --authorise-with across lbx
- Clarify which enrolled device authorises adding a new device
- Distinguish enrolled and new devices in FIDO approval prompts and show eligible labels
- Complete bare Lockbox aliases from an unlocked Linux keyring and preserve Bash prefixes
- Clarify FIDO PIN failures, simplify device enrolment and complete CLI targets
- Exercise hardware and profile CLI lifecycles and record native API boundaries
- [release candidate] Prepare cli release: CLI 0.7.3, bindings
- Publish the native authenticator before its Vault and CLI consumers
- Select the system machine Vault for provisioning and export and show file SHA-256 on both sides
- Expose desc as a Lockbox description alias and link it from vault lockboxes help
- Use signed Lockbox settings with structured topology paths and retire key-server TOML
- Keep variable path conflicts in the editor, reuse parent paths and activate green GTK actions with Enter
- Send Windows console paste as UTF-16 input events in the ConPTY test
- Map every key server setting to Lockbox variables and document native HTTPS migration
- Attach the Windows editor fixture to ConPTY and allow for cold desktop builds
- Drain terminal output before waiting for macOS editor exit
- Prefer the verified local signing owner for ambiguous signed writes and simplify examples
- Pass the PTY window size with a portable raw pointer
- Edit the existing variable path and explain naming conflicts inline
- Protect Profiles with a Linux desktop PIN, keyring factor and offline recovery
- Merge branch 'lbx-variable-editor' into HEAD
- Unify Profile protection for passwords and key pairs and separate device enrolments from keys
- Remove the generic rotation reminder from bulk migration output
- Support the Lockbox variable editor on Windows and macOS
- Stage the authenticator with Rust bindings and isolate the CLI argument test
- Support named FIDO2 keys, multi-device selection and independent credential removal
- Add a multiline Lockbox variable editor
- Configure the key server from signed Lockbox variables and encrypt persistent state (#376)
- Show target-first Profile commands and machine Vault verification in CLI help
- Merge reVault key server and profile sharing updates
- Improve key server installation, diagnostics, verification email and reVault branding
- Merge hardware-protected Profiles, desktop access controls and machine Vaults
- Protect Profiles with FIDO2 and independent passphrases, add desktop consent and machine-bound Vaults
- Move single-lockbox diagnostics and --deep to vault lockboxes doctor
- Fix #368: keep rename as the only profile rename command
- Fix #368: back up all profiles and restore mapped names

## 0.7.0

reVault CLI and bindings 0.7.0

Upgrade the CLI and every application that shares your Vault or Lockboxes
together. This release writes Lockbox format 6. Vault structure 3 stays the
same, but its encrypted container changes. Older clients cannot open migrated
files.

Before migration, stop other writers, make a separate backup and confirm
you have the credentials for each file. Run the following command to upgrade
the configured Vault and the Lockboxes it remembers.

    lockbox doctor migrate all --replace

Review any failures and rerun after correcting them. For files outside the
Vault's list, use the following command for each file.

    lockbox doctor migrate lockbox path/to/archive.lbox --replace

Reopen migrated files and check their contents and access before removing
versioned backups. Protect older copies because they retain their original
credentials and encryption. Migration from format 5 rotates Profile keys.
Check shared access with your contacts after upgrading.

Format 6 binds the cryptographic suite to the authenticated archive. Signed
commits require both Ed25519 and ML-DSA-87. Contact encryption combines X25519
and ML-KEM-1024. The CLI selects the suite automatically.

New password slots use Argon2id with 128 MiB of memory and three passes.
Use a unique, randomly generated password or passphrase. New CLI passwords
require at least 15 characters.

Key server operators should verify TLS support before clients upgrade.
Publishing, exchange and replication require TLS 1.3 with X25519MLKEM768
and AES-256-GCM or ChaCha20-Poly1305, including at reverse proxies.
Server certificate authentication still uses conventional signatures.

## 0.7.0-dev.1

- Read and write format-6 Lockboxes with hybrid ML-KEM-1024 recipient keys and ML-DSA-87 owner signatures. Use the reVault CLI to migrate earlier Lockboxes and restore Contact access.

## 0.6.2

- Correct Unicode compatibility test for the pinned format-four reader
- Document the corrected Ruby Linux runtime baseline
- Merge branch 'issue-343-linux-glibc-baseline'
- Fix #343: build Linux bindings on Debian 12 and gate frozen Ruby gems
- Merge branch 'issue-209-language-docs'
- Fix #209: add per-language installation and usage guides
- Merge branch 'issue-217-publication-closeout'
- Fix #217: document building the C++ facade from public SDKs
- Merge branch 'issue-341-headless-consent'
- Fix #341: configure independent suspend protections and test headless init
- Merge branch 'issue-338-repeat-migration'
- Fix #338: authenticate closed current archives during repeated migration
- Merge branch 'issue-339-publish-output'
- Fix #339: make profile publication output readable with explicit script formats
- Fix #340: explain upgrading legacy clients after format migration
- Remove completed CLI 0.6.1 trusted publication exception
- Allow approved CLI 0.6.1 crate-only trusted publication
- Remove completed CLI patch workflow and defer binary release
- Merge commit '92302578'
- Add explicit build-only CLI hostname patch release workflow
- Prepare CLI 0.6.1 primary key-server hostname patch
- Link legacy key-server settings to current exchange documentation
- Add native HTTPS and automatic ACME renewal to key server

## 0.6.1

- Fix Ruby frozen gem contents and Fiddle dependency

## 0.6.0

- Record migration dependency publication and private advisory review
- Record packaged format-4 migration qualification
- Prepare security release notes and include format-4 exporter bootstrap
- Update doctor and future-format regressions for format 5
- Complete exchange binding conformance and dependency locks
- Harden Profile backup buffers and cover security boundaries
- Record original #226 history after current-main integration
- Fix #226: integrate full reciprocal exchange across CLI and bindings
- Record completed branch audit and intentional holdbacks
- Merge #322 headless documentation and retained validation evidence
- Merge already-integrated fix branch histories
- Record local 0.6.0 integration validation
- Record local integration in security release checklist
- Merge format-5 descriptions and security work
- Merge plaintext read-only binding support
- Merge October dependency updates
- Expose plaintext read-only archive opening across bindings
- Update Cargo dependencies for October 2026
- Fix #4142: expose unencrypted read-only lockboxes to Java
- Merge #324 mutation regression into main
- Document #324 historical storage fix boundary
- Fix #324: retain mutation regressions and verify deleted files
- Merge #324 historical fix documentation
- Document #324 historical storage fix boundary
- Merge #324 mutation regression into format-5 work
- Fix #324: retain mutation regressions and verify deleted files
- Implement #333: native item descriptions in format 5
- Merge branch 'security/advisory-fixes-2026-10' into issue-333-descriptions
- Document security release and disclosure checklist
- Merge branch 'security/advisory-fixes-2026-10' into issue-333-descriptions
- Fix #333: add multiline descriptions to variables and forms
- Harden key sharing and Vault I/O boundaries
- Fix Swift read-only signing key disposal in conformance
- Fix Dart conformance formatting after Vault merge
- Merge branch 'issue-334-readonly-vault-credentials'
- Merge branch 'fix-clippy-ci-gate'
- Fix Rust Clippy warnings in recovery commands
- Fix #334: test reader locks in Android native conformance
- Fix #334: isolate lock timeouts in process tests
- Fix #334: run reader lock tests on desktop CI
- Fix #334: test read-only Vault locks across processes
- Fix #334: allow credential reads from read-only vaults
- Improve helper guidance and invalid path diagnostics
- Recover verified files and preserve partial ranges with diagnostics
- Add revault-tool install command
- Compile Android acceptance runners before emulator startup
- Use executable DCli SDK for Android release jobs
- Fix Android release setup and candidate test fixtures
- [release candidate] Prepare Dart 0.5.2
- Add Android support for Dart and native C/C++ bindings
- fix: report newer lockbox formats across language bindings
- Repair binding publication retries and preserve tag-triggered releases [skip ci]
- Fix Rust-compatible resolution for terminal crate releases [skip ci]
- Fix #322: bound D-Bus credential and connection waits
- Fix #322: remove native D-Bus dependency from Linux CLI
- Fix #226: add reciprocal invitation-scoped key exchange
- Update standalone Rust binding lockfile for x25519 3
- Merge fa17c691e045693fcc668a25719dff057e58a946 into 689a2bc2a292d02bee819e968768dcbb333ea8a9
- fix(release): normalize Windows package paths
- ci: scope Dart releases to Dart conformance
- fix(release): avoid Windows evidence stack overflow
- fix(windows): avoid Rust TLS during DLL teardown
- style: format Dart conformance with CI SDK
- docs: allow mechanical release metadata changes
- docs: define efficient release monitoring
- release: prepare Dart revault_api 0.3.2
- release: publish Dart revault_api 0.3.1
- ci: add Dart-only release tags
- feat: prepare Dart 0.3 API and standalone vaults
- feat(cli): replace sync with mirror projects
- Add explicit sync rule inspection and clearing
- Clarify sync safeguards and stored rules
- Document target-first sync usage
- Refine sync metadata naming and help
- Fix #267: add safe directory synchronization
- fix native last-error conformance
- fix PHP release conformance
- fix(windows): retry named-pipe reconnect gaps
- fix(lua): decode signed FlatBuffer vtable offsets
- fix(lua): decode signed FlatBuffer vtable offsets
- fix(windows): retry transient agent probes
- fix(kotlin): install Gradle 8.13 on JDK 22
- fix(kotlin): align conformance Gradle version
- fix(windows): clear stale mutex error state
- fix(windows): clear stale mutex error state
- fix(windows): enforce a single session agent
- test(windows): persist native phase output
- fix(dart): match stored profile email in conformance
- test(native): isolate and time conformance phases
- fix(dart): use public package entry point in conformance
- fix(conformance): dispatch Windows agent child
- fix(conformance): dispatch Windows agent child
- test(conformance): bound Windows agent shutdown
- fix(conformance): preserve all moved form values
- fix(release): normalize Windows conformance workspace
- fix(release): support MSVC C conformance build
- fix(release): normalize Windows CMake paths
- fix(release): validate C conformance artifact paths

## 0.5.2

- Add Android native assets for ARM64 devices and x86-64 emulators, requiring
  native API level 23 or later and supporting 16 KB page alignment. Apps must
  also meet their Flutter SDK's minimum API level. ARM32 is excluded.
- Document app-private storage paths and explicit Vault passphrases on Android;
  Android Keystore automatic unlock and the desktop Session Agent are not included.
- Adapt Android secure-memory pools to the app's locked-memory budget while
  retaining memory locking, guard pages, and dump/fork exclusions.
- Report lockboxes written by newer unsupported formats with a clear upgrade
  error while preserving the original archive.

## 0.5.1

- Prepare frozen exporter dependencies before offline CLI tests
- Use registered release identity and resolve Dart helper dependencies
- Repair merged API coverage and fuzz workspace validation
- Publish migration dependencies and retirement notices through trusted CI
- Consolidate historical migrations and validate releases from main
- Merge format-4 development into main and preserve integrated CLI fixes
- Restore deferred format-4 sources for main integration
- Fix published v3 exporter pin and keep legacy fixtures unpublished
- Record published CLI 0.4.1 compatibility line
- Prepare cli release: CLI 0.4.1, bindings
- Regenerate CLI MSI definition for all four binaries
- Keep IPC smoke credentials private and separate build timeout
- Refresh Rust binding locks after native D-Bus removal
- Fix release readiness checks for the format-3 CLI
- Allow release preparation from prerelease source versions
- Merge recovery and alias-list fixes into #327
- Merge main into #327 and preserve standalone creation
- Recover historical archives with current CLI and preserve access
- Merge alias resolution fixes into migration branch
- Fix historical migration unlock and add bulk migration
- Resolve bare lockbox names through local files and aliases
- Update documentation for plural CLI command groups
- Use plural CLI groups and fix Vault container migration
- Restore format-3 compatibility and defer v4 recovery
- Fix #327: register lockbox aliases during create
- Unify lockbox selection and require explicit archive creation
- Fix exact variable moves and renames

## 0.5.0-dev.1

- Reserve the 0.5.x compatibility line for archive format 4 development.
- Retain the release tooling and package fixes from the format-3 releases.

## 0.4.1

- Update the native build-hook dependency to support its current release and
  native-library architecture validation. Archive format remains 3.
- Align the generated package-version metadata with the package manifest.

## 0.4.0

- Bundle the format-3 native engine, compatible with archives produced by
  reVault CLI 0.0.17. Format-4 development changes are excluded.
- Start the 0.4.x archive and Vault compatibility line. Patch releases in this
  line preserve persisted-format compatibility across the CLI and bindings.
- Retain native assets for Linux, macOS, and Windows on x64 and ARM64.

- Hide xtask development tasks behind revault-tool
- Consolidate development commands in revault-tool

## 0.3.15

- Improve release version selection
- Prepare all release: CLI 0.2.0, bindings 0.5.0
- Prepare all release: CLI 0.1.0, bindings 0.4.0
- Match CI test sharding during dependency upgrades
- Serialize dependency upgrade validation tests
- Fix CLI test Clippy warnings
- Remove obsolete DVault design documents
- Add automated dependency upgrades
- Improve release monitoring and fix CLI auto-open test failures
- Prepare cli release: CLI 0.0.19, bindings
- Simplify release commands and report binding publication status
- Refresh fuzz lockfile during release preparation
- Prepare all release: CLI 0.0.18, bindings 0.3.16
- fail matrix validation promptly
- fail release validation faster and show wait progress
- Prepare all release: CLI 0.0.17, bindings 0.3.15
- report release CI failures with job details
- Prepare cli release: CLI 0.0.16, bindings
- Remove the superseded Dart implementation
- Consolidate branch histories and use main as the default
- Add CI release candidates with resumable CLI-first promotion
- Route language binding file operations through Rust
- Require Rust-owned binding operations unless explicitly approved
- Support read-only lockboxes with archive handle locking
- Fix lockbox moves across filesystems and clarify move guidance
- Add password profiles and release CLI 0.0.14 (#306)

## 0.5.0

- Prepare all release: CLI 0.1.0, bindings 0.4.0
- Match CI test sharding during dependency upgrades
- Serialize dependency upgrade validation tests
- Fix CLI test Clippy warnings
- Remove obsolete DVault design documents
- Add automated dependency upgrades
- Improve release monitoring and fix CLI auto-open test failures
- Prepare cli release: CLI 0.0.19, bindings
- Simplify release commands and report binding publication status
- Refresh fuzz lockfile during release preparation
- Prepare all release: CLI 0.0.18, bindings 0.3.16
- fail matrix validation promptly
- fail release validation faster and show wait progress
- Prepare all release: CLI 0.0.17, bindings 0.3.15
- report release CI failures with job details
- Prepare cli release: CLI 0.0.16, bindings
- Remove the superseded Dart implementation
- Consolidate branch histories and use main as the default
- Add CI release candidates with resumable CLI-first promotion
- Route language binding file operations through Rust
- Require Rust-owned binding operations unless explicitly approved
- Support read-only lockboxes with archive handle locking
- Fix lockbox moves across filesystems and clarify move guidance
- Add password profiles and release CLI 0.0.14 (#306)

## 0.4.0

- Match CI test sharding during dependency upgrades
- Serialize dependency upgrade validation tests
- Fix CLI test Clippy warnings
- Remove obsolete DVault design documents
- Add automated dependency upgrades
- Improve release monitoring and fix CLI auto-open test failures
- Prepare cli release: CLI 0.0.19, bindings
- Simplify release commands and report binding publication status
- Refresh fuzz lockfile during release preparation
- Prepare all release: CLI 0.0.18, bindings 0.3.16
- fail matrix validation promptly
- fail release validation faster and show wait progress
- Prepare all release: CLI 0.0.17, bindings 0.3.15
- report release CI failures with job details
- Prepare cli release: CLI 0.0.16, bindings
- Remove the superseded Dart implementation
- Consolidate branch histories and use main as the default
- Add CI release candidates with resumable CLI-first promotion
- Route language binding file operations through Rust
- Require Rust-owned binding operations unless explicitly approved
- Support read-only lockboxes with archive handle locking
- Fix lockbox moves across filesystems and clarify move guidance
- Add password profiles and release CLI 0.0.14 (#306)

# Changelog

## Unreleased

- Preserve explicit and inherited native library overrides across repeated
  `Revault.load()` calls and resolve Dart native extensions through the same
  selected library.
- Add a relocated executable regression test covering native override loading,
  persisted binary content, and translated platform credential errors.

## 0.3.12

- Restore the optional `Revault.load(nativeLibraryPath: ...)` installer hook
  while retaining native-assets loading as the default.
- Allow the bundled native client to use a session agent from a different
  package release when both implement the same agent protocol.
- Added encrypted Lockbox descriptions through `description`, `setDescription`,
  and `clearDescription`. Descriptions use existing encrypted variable storage,
  so the `.lbox` format version is unchanged.
- Add a runnable vault-and-lockbox quick start and clarify installation,
  package examples, and links to the reVault manual.
- Declare WebAssembly as a supported Dart target.

## 0.3.6

- Add process-local lockbox handles with deterministic `close` support.
- Add agent-backed lockbox handle acquisition without extending the agent TTL.
- Add explicit platform credential context support for sudo-safe vault access.

## 0.3.5

- Throw `VaultPassphraseAccessException` with platform credential-store recovery
  guidance when a remembered Vault passphrase cannot be retrieved.

# 0.3.3
- feat(dart): bundle native rust libraries with build hooks
- docs(bindings): added worked examples to each method.
- fix(release): normalize Windows package paths
- fix(release): avoid Windows evidence stack overflow
- Fix #270: define identifier case sensitivity
- Fix #271: disallow variable directory collisions
- Fix #269: accept move destination directories (#274)


## 0.3.2
- Refresh the checked Rust binding lockfile used by the release validation
  workflow.
- Use Dart native assets and build hooks to bundle the target-specific carrier.

## 0.3.1

## 0.3.0

- Breaking: rename the runtime entry point from `Vault` to `Revault` and use
  `Vault` exclusively for the persistent local security store.
- Breaking: create and open archives through `Lockbox.create`, `Lockbox.open`,
  `Lockbox.createInMemory`, and `Lockbox.openBytes`.
- Breaking: accept `SecretString` for passphrases and passwords and
  `SecretBytes` for binary keys so callers can wipe owned secret buffers with
  `close()`.
- Add `SecretBytes.fromString` for UTF-8 text stored in binary secret fields.
- Breaking: name Vault signing identities `ProfileSigningKeyPair` and
  `ProfileSigningPublicKey`; retain “owner” only for the Lockbox owner role.
- Replace the misleading `LocalVault` facade with the explicit singleton
  `AgentSession`. Ordinary lockbox operations no longer use the agent.
- Add process-local `Lockbox.close` and `Vault.close`; agent-held keys are
  managed independently with `AgentSession.closeLockbox` and `closeAll`.
- Allow credential-free `Lockbox.open(path)` to open the default Vault through
  its platform-stored passphrase and resolve the lockbox credential there; it
  never consults the agent.
- Replace stringly typed key formats, cache policies, worker policies, workload
  profiles, and agent activity kinds with Dart enums.
- Throw `RevaultException` with structured native details instead of requiring
  callers to inspect `lastError` and `lastErrorDetails`.
- Expand public API documentation, including credential provenance, secret
  lifetimes, and the security consequences of platform-stored passphrases.
- Keep generated native operations under `lib/src` so they are not package API.
- Expose only `package:revault_api/revault_api.dart` as a public Dart library.

See `UPGRADING.md` for the complete 0.2.x migration guide.

## 0.2.0

- Initial complete lockbox and vault API binding.
- Initial binary structured transport and concrete result models.
- Linux, macOS, and Windows native runtime discovery for x86-64 and ARM64.
