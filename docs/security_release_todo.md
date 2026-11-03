# Security release TODO

## Publication closeout — November 3, 2026

Package publication and coordinated advisory disclosure are complete. Bindings
0.6.2 passed candidate `41411932831` from main
`a3fcdbd9559ebed61557d5ac7d6ad102785100e4`. Publication resumed successfully
after the crate-specific trusted publisher was corrected. Registry payloads
and companion package trees were checked against the sealed candidate.
Already-public versions and tags were preserved.

The corrective `revault_secure_memory` 0.1.1 publication passed run
`41545983359` from main `d249065dc3ea304af03c2742934d140bd34c9341`.
A public Rust 0.6.2 consumer passed Lockbox and Vault lifecycles after updating
that dependency. Fresh resolution selects 0.1.1; existing Cargo lockfiles may
retain 0.1.0 and should run
`cargo update -p revault_secure_memory --precise 0.1.1`.

All eight advisories are public. CLI 0.6.0 and bindings 0.6.0/0.6.1/0.6.2
GitHub release notes link to them and include the Rust update guidance.

This closeout did not deploy a production server or verify its installed
revision. RustSec submissions were not made. At the last binary-release check,
the CLI 0.6.1 crate was public but its GitHub binary release was absent;
verify that separate publication before claiming binary delivery.
Issues #350 (intermittent Android startup) and #353 (publication provenance
guard) remain follow-ups.

Public advisory records:

- [GHSA-6wg9-rg68-69v6](https://github.com/onepub-dev/reVault/security/advisories/GHSA-6wg9-rg68-69v6)
- [GHSA-hm5c-7xh9-3wgc](https://github.com/onepub-dev/reVault/security/advisories/GHSA-hm5c-7xh9-3wgc)
- [GHSA-xww5-725p-f6hc](https://github.com/onepub-dev/reVault/security/advisories/GHSA-xww5-725p-f6hc)
- [GHSA-48j6-c3j4-83m3](https://github.com/onepub-dev/reVault/security/advisories/GHSA-48j6-c3j4-83m3)
- [GHSA-7jxm-8453-75wf](https://github.com/onepub-dev/reVault/security/advisories/GHSA-7jxm-8453-75wf)
- [GHSA-rgp7-g6f6-jx3f](https://github.com/onepub-dev/reVault/security/advisories/GHSA-rgp7-g6f6-jx3f)
- [GHSA-gx4w-7f7m-jr43](https://github.com/onepub-dev/reVault/security/advisories/GHSA-gx4w-7f7m-jr43)
- [GHSA-xcpq-38j3-f3wj](https://github.com/onepub-dev/reVault/security/advisories/GHSA-xcpq-38j3-f3wj)

## Earlier checkpoints

Historical status on 2026-11-02: CLI 0.6.0 and 0.6.1 and most binding packages are public.
The first fixed Rust versions in the advisory mappings are also public and
not yanked. All eight advisories remain private drafts pending coordinated
closeout. Ruby 0.6.0 gems were empty; public 0.6.1 gems contain the validated
payloads, but Linux artifacts require glibc 2.39 and fail on Debian 12.
Bindings 0.6.2 is being qualified to restore the Debian 12 baseline and update
active zip/rustls dependencies. Rust 0.6.1 publication stopped at a missing
crates.io trusted-publisher entry; the final corrected publication will use
0.6.2, preserving the partial 0.6.1 record. The operator has configured the
new consolidated crates.io publisher. Candidate `41361552039` failed qualification; #349 repairs its identified
prerequisite, lint and CLI coverage failures. Candidate `41392531422` was cancelled after an API-review manifest omission;
its native Linux jobs and strict Clippy passed. The omission is corrected.
Candidate `41393746205` was cancelled after the Android 16 KiB Flutter
acceptance job timed out. #350 tracks diagnosis; focused non-publishing run
`41400976269` passed, but replacement candidate `41401952839` again stalled
after Flutter APK installation. Corrected combined diagnostic `41409573929`
passed twice on fresh runners. #350 remains open because the original launch
stall is not conclusively explained. A fresh successful full candidate is
required before publication.

Candidate `41411932831` subsequently passed all gates from main
`a3fcdbd9559ebed61557d5ac7d6ad102785100e4`. Publication run `41443362028`
completed with only Rust publication failing: crates.io rejected
`revault_publish_protocol` 0.0.60 after accepting `revault_lockbox_api` 0.0.66.
All non-Rust publication jobs succeeded. The operator is checking the
crate-specific trusted publisher. Resume this same candidate after correction;
preserve all already-public versions. Public-package verification is underway.
Advisory release guidance is updated but all eight advisories remain private.
See the [November 2 checkpoint](history/release-closeout-2026-11-02.md).

Historical status on 2026-10-25: eight findings from the October security review had
private draft GitHub security advisories. The fixes are committed on
`security/advisory-fixes-2026-10` at `8e93aaebebf3517bdc3a5282e4bceda6dff771c1`.
They are integrated into local `main`, with additional Profile backup hardening
and regression coverage at `458d077c`. Integrated main was pushed at `ec0d9030`
to start the authorized release pipeline. Corrected migration helpers
`revault_migrate_v4` 0.1.1 and
`revault_migrate_v2` 0.1.1 are published;
the fixed CLI/bindings and private
advisories are not yet published. The affected
Rust packages passed offline locked `cargo check --all-targets` and Clippy with
warnings denied; those checks do not establish release readiness. The private
advisories are the source of truth for finding details. Keep them private until
coordinated disclosure.
The [local 0.6.0 integration checkpoint](history/release-0.6.0-integration-2026-10-24.md)
records checks completed so far and the remaining release gates.

Use the normal [release process](release_process.md) and the compatibility
contract in [AGENTS.md](../AGENTS.md). This list tracks the additional security
work for that release. Publication and production deployment require explicit
authorization. The user authorized package publication and coordinated advisory
disclosure on October 25. Production deployment still requires separate
authorization. See the [October 25 review](history/security-release-review-2026-10-25.md).

## Before package publication

- [x] Review each fix and its private advisory together. Confirm that the
  impact, severity, affected versions, and proposed mitigation still match the
  code. Check whether each published crate, CLI, or binding actually exposes
  the affected behavior; do not mark an unaffected package as vulnerable.
- [x] Merge the intended fixes into local `main`.
- [x] Prepare and validate an exact release candidate from `main`, including
  focused security regressions where
  needed, installed package checks, and the applicable cross-language and
  within-line compatibility checks. Record the candidate revision and results.
- [x] Assign new, never-before-published versions to every affected public
  package. Keep the CLI and bindings in the correct archive/Vault compatibility
  line. Record, for each advisory, the last affected version and first patched
  version of every relevant ecosystem package.
- [x] Prepare security entries in the relevant package changelogs and release
  notes. Give users the upgrade path and link to the advisory once public;
  avoid publishing exploit details ahead of the coordinated release.
- [x] Review the key-server deployment plan separately. A patched crate does
  not remediate a running server. Determine whether the private advisories call
  for credential or token invalidation or other incident response.

## Publication and disclosure

- [x] Publish the validated packages from `main` and verify registry versions
  and artifacts.
- [ ] Verify the deployed key-server revision and any required remediation;
  deployment requires separate production authorization.
- [x] Update all eight GitHub advisories with accurate affected and
  patched package versions, impact, mitigations, and public release links.
  Include binding packages only where their published versions are affected.
- [x] Publish the advisories promptly after the fixes are available. Check that
  the public records contain the correct package names and version ranges so
  dependency alerts can identify affected users. Request CVE identifiers only
  if useful; they are optional.
- [x] Publish the changelogs and release notes with advisory links.
- [ ] Determine and arrange necessary notices to affected hosted users after
  checking their deployed versions.
- [ ] After public disclosure, consider RustSec submissions for qualifying
  crates, using the published GHSA identifiers as aliases. RustSec submissions
  are public; do not submit them while an advisory is still embargoed.

## Closeout

- [ ] Verify installed versions from each relevant registry and the deployed
  server version. Check advisory package mappings and fixed-version links after
  GitHub processes the records. Record any failed or partial publication and
  resume only unpublished work; never overwrite a public version or tag.
- [ ] Mark each advisory resolved only when its applicable package or deployed
  service is actually patched and users have a public upgrade or mitigation
  path. Keep any unresolved exposure visible in the advisory.
