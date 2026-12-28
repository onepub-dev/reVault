# Format versioning and migrations

The [release compatibility contract](../AGENTS.md#release-version-compatibility-contract)
defines compatibility lines. Before 1.0 a line is `0.minor`; from 1.0 onward
it is the major version. Archives and persisted Vault data must remain readable
in both directions within that line. A breaking persisted-format change needs
a new line and validation of supported migration paths.

Archive formats, Vault structure/container formats and package release numbers
are separate identifiers. A version bump alone does not demonstrate compatibility
or release readiness.

## Maintained references

- [Versions and compatibility](../manual/develop-with-revault/compatibility.md)
  describes the manual's release scope and user-facing contract.
- [Migration procedure](../manual/maintain-and-recover/migrating-between-versions.md)
  describes explicit migration and source-preservation behavior.
- [Retained fixture inventory](../rust/revault_migration/tests/retained/README.md)
  records historical writers and the logical contents of immutable test archives.
- [V4 work entry point](archive_v4_plan.md) locates development plans and
  outstanding qualification evidence.

## Engineering requirements

### Vault structure 4

The 0.8 compatibility line requires an encrypted Vault device directory.
Lockbox format 6 is unchanged. Structure 3 in the current container uses
the raw archive export so that Profile bindings, aliases and unknown records
survive. Verify the imported archive before converting hardware enrolments
in the staging directory. Then validate the structure 4 directory and bind
the staged file fingerprint to the migration journal before replacement.
Older containers still use their frozen exporters. See the
[device migration procedure](decisions/009-vault-devices.md).

### Format 6

The current writer uses `LBX6HDR`, archive version 6, and suite 2 in
the authenticated mode word. The migration reader accepts the original
development suite 1. The CLI upgrades the suite by rewriting the archive
through the verified migration workflow. An unsupported suite requires a
compatible build. Never assign a new meaning to an existing identifier.
Key-directory version 2 identifies the
hybrid Contact wrap as kind 3. Algorithm sizes, domains and signature
requirements are specified in the [security model](security_model.md).

An isolated exporter opens the historical source and checks the local
Profile signing keys against its authenticated owner. The importer creates
a fresh content key, wraps it for the retained local access methods, signs
the result, and compares its reopened contents to the encrypted migration
artifact. The local Vault records any removed Contact access. The
restoration entry identifies the archive and destination path. Restoring
access records the replacement key fingerprint and a digest of the wrapped
grant before committing, so a retry can verify the exact persisted grant.

### Maintaining the migration chain

Keep one frozen reader package per native container. Each package contains
both archive and Vault commands. Select it by the source container even
when the Vault structure version differs. Change a historical package only
for a demonstrated defect, including an applicable security defect, or
a required fact that the reader cannot report. A routine dependency version
update is not by itself a reason to change the package. Triage security
advisories against the actual exporter dependency graph, affected versions,
build and execution paths, and supported platforms. Record the finding, including why
an advisory does or does not affect migration.

For an affected exporter, make the smallest effective source or dependency
change, preserve its historical format behavior and provenance, and publish a
new patch version. Never replace an already-published package. Update the
CLI's exact exporter registration only after validating the packaged migration
and the new version's availability from crates.io. Retain old package versions
and immutable fixtures for reproducibility.

The reader authenticates the source, reports matching credentials and
exports encrypted records. The current CLI decides whether to authorize
replacement and which grants to issue. It retains the original on failure.
A missing owner match prevents rotation even when a recipient can read.

The migration schema describes logical records independently of storage
and cryptographic suites. Add one adjacent adapter in
`rust/revault_migration/src/schema.rs` for each new schema. Adapters run in
order on each decoded record, including during key rotation. Existing steps
preserve absent optional fields. Schema 2 added directory and permission
metadata, schema 3 added password Profiles, and schema 4 added descriptions
for individual items. Binary file frames retain their layout through all
four schemas. No intermediate native archives are required.

When adding a native writer, retain a reader and immutable fixtures for
the preceding format. Change the migration schema only when logical
records require it. Verify old and new sources through the same importer.

### Release qualification

Keep historical readers/exporters versioned and preserve native fixtures with
their producing versions and expected logical records. Verify migrations through
independent reopen/read operations, including subsequent supported mutations.
Validate CLI/binding interoperability and persisted Vault compatibility across
the supported release combinations. Preserve the source until the replacement
has been validated and installed safely.

Exporter registrations must identify available, compatible versions. Check
the actual dependency graph and package availability before publishing; do not
reuse an old prose publication order as a release checklist.

The [previous engineering narrative](https://github.com/onepub-dev/reVault/blob/bc85ea5c3957cf3421da713f5dd4b16965771dce/docs/format_versioning_and_migrations.md)
is retained in Git history. Its assertions about the then-current format,
retained readers, fixtures and release order are not current qualification evidence.
