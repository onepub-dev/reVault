# Migrating between versions

reVault aims to have a stable format for archives and the vault.

From time to time, a format revision may be necessary. reVault includes migration commands for upgrading Vaults and Lockboxes between versions.

Vault structure version 3 adds password Profiles. Upgrade an existing version 2 Vault before using this feature:

```bash
lbx doctor migrate vault --replace
```

The migration retains the previous Vault as a versioned backup. Older clients reject version 3 Vaults for normal Vault operations, protecting password Profiles from tools that do not understand them. Vault structure version 3 is separate from its Lockbox container version. The 0.5.x releases use container format 4; 0.6.x uses container format 5 and still uses Vault structure version 3. Older Vault containers and standalone Lockboxes require migration before a 0.6.x client can open them.

## An older client reports a corrupt header after migration

Some 0.5.x clients report `corrupt lockbox header` when opening a valid
format-5 archive written by 0.6.x. Those older readers do not recognize the
newer header. This message alone does not establish that the migration damaged
the file.

Upgrade the CLI used by the failing script to 0.6.1 or a later compatible
0.6.x release. If installed through Cargo:

```sh
cargo install revault_cli --version 0.6.1 --locked
lbx --version
lockbox --version
```

Check the executable path used by the script or service as well as your
interactive shell. Applications must also update their language binding to the
0.6.x compatibility line; upgrading the CLI does not update a library embedded
in an application. Reopen with the updated client and verify the expected
contents. Retain migration backups until verification is complete. Do not
overwrite the header or run recovery solely to make the old client accept it.

Current 0.6.x readers recognize an identifiable future-format header and
report that a newer client is required, without trying to decode the unknown
layout. That improvement cannot change an already-installed 0.5.x executable.
There is no automatic downgrade from format 5 to format 4.

## Migrating a reVault vault or archive

reVault vaults and archives use independent on-disk formats. You can migrate each independently, however your vault must be migrated first.

Use the `lockbox doctor migrate` command when a newer reVault release reports that a vault or archive uses an older format. `doctor` groups health checks, recovery, and format maintenance in one place. The migration command upgrades Lockboxes and the Vault to the latest format supported by the installed CLI.

You don't need to migrate all of your archives at once, but you will need to migrate them before you can access an archive with the latest CLI version.

### Before you start

Make sure that:

* no other reVault process is writing to the vault or archive;
* you know the Vault passphrase, unless the platform credential store can provide it;
* the migrated Vault contains a Profile key or remembered Lockbox password that can open the Lockbox; if it does not, and the Lockbox has password access, you know that password; and
* you have enough free disk space for a complete new copy of the vault or archive you are migrating.

Migration does not delete the source when an output path is supplied. It creates and validates the new artifact first, so the source can be kept until you have confirmed the result.

### Migrate the Vault and all known Lockboxes

To upgrade the configured Vault and every Lockbox remembered by it in one command:

```console
lbx doctor migrate all --replace
```

The Vault is migrated first. If that fails, Lockbox migration does not start.
Otherwise, the command attempts each known Lockbox and reports failures by path,
including missing files and identity mismatches. It exits unsuccessfully if any
Lockbox could not be migrated; successful migrations retain their versioned backups.
Already-current formats need no migration. Files that the Vault does not know
about must be migrated individually.

The command requires `--replace` and uses the same validation and backups as
individual migrations. Missing Lockboxes are never recreated. Correct any
reported failures and run the command again.

### Migrate a vault

The vault command operates on the configured default vault.

To migrate your Vault and replace the existing file, use:

```
lockbox doctor migrate vault --replace
```

If you want a safer path you can do a migration to a separate vault via:

```console
lockbox doctor migrate vault --output ~/.local/share/lockbox/vault-migrated
```

The CLI obtains the Vault passphrase through the normal Vault access flow, or from `LOCKBOX_VAULT_PASSWORD` in agentless automation. If none is available, it prompts for the passphrase.

For example, in automation where the password is supplied by a protected secret store:

```console
LOCKBOX_VAULT_PASSWORD="$VAULT_PASSWORD" \
  lockbox doctor migrate vault --output "$WORK_DIR/vault-migrated"
```

Temporary file artifacts created to facilitate the migration are encrypted with a temporary migration key.

After migration, the new vault is at the path passed to `--output`. Point the CLI at that vault according to your normal vault configuration, then verify that profiles, forms, variables, and keys are present before removing the old vault.

### Migrate an archive

Before you migrate an archive you must first migrate the local vault.

Pass the archive path and a separate output path:

```console
lockbox doctor migrate lockbox secrets.lbox --output secrets-migrated.lbox
```

Migration unlocks the older archive directly; you do not need to run `open`
first or enable Auto Open. The CLI tries current and historical Profile keys,
remembered Lockbox passwords, and password Profiles in the migrated Vault.
If none can unlock the archive and it has password access, supply its passphrase
through `LOCKBOX_PASSWORD` or the secure prompt.

The vault must already exist and be in the current format. If the vault exists use the above vault migration guide to migrate the vault.

If the Vault does not exist, restore a Vault backup or initialise a new Vault and restore the required Profile backups with `lbx vault profiles restore`. A newly initialised Vault does not contain the old Profile keys and cannot open Lockboxes that relied on them.

You can now migrate your archives:

`lockbox doctor migrate lockbox secrets.lbox --output secrets-migrated.lbox`

For agentless automation, provide the Vault passphrase through a protected environment variable:

```console
LOCKBOX_VAULT_PASSWORD="$VAULT_PASSWORD" \
  lockbox doctor migrate lockbox secrets.lbox --output secrets-migrated.lbox
```

Add `LOCKBOX_PASSWORD` only when the Vault does not contain a Profile key or remembered Lockbox password that can open the Lockbox:

```console
LOCKBOX_PASSWORD="$ARCHIVE_PASSWORD" \
  LOCKBOX_VAULT_PASSWORD="$VAULT_PASSWORD" \
  lockbox doctor migrate lockbox secrets.lbox --output secrets-migrated.lbox
```

Open the migrated archive and check important paths before replacing or removing the original:

```console
lockbox secrets-migrated.lbox open
lockbox secrets-migrated.lbox list /
lockbox secrets-migrated.lbox cat /path/to/important-file
lockbox secrets-migrated.lbox close
```

Archive migration creates a new signed commit chain. The files, forms, and other logical records are migrated, but the old archive's public commit and signature history is not copied into the new archive. The new archive uses the current format. For signed v2/v3 archives it retains the established signing owner; the matching signing key must be available in the migrated Vault, including historical Profile generations. Missing signing material is an error rather than permission to substitute a different owner. Only committed reachable contents are imported; abandoned allocations and free space are omitted.

### Mirror projects after migration

Migration preserves mirror project configuration and managed files, including
source and destination paths, include/exclude rules, removal policy, and host
directory identity. Older projects without a strict setting retain the default
of `false`. Migration does not rebind a mirror to a different host directory.

After opening the migrated Lockbox, inspect a project's configuration and planned
changes before updating it:

```console
lockbox secrets-migrated.lbox mirrors project info
lockbox secrets-migrated.lbox mirrors project status
lockbox secrets-migrated.lbox mirrors project update
```

Replace `project` with the stored project name. Ownership checks and empty-source
safety checks still apply after migration.

### Replacing the source in place

If you have backups of your archives then you can use the `--replace` switch perform the replacement automatically:

```console
lockbox doctor migrate vault --replace
lockbox doctor migrate lockbox secrets.lbox --replace
```

`--replace` cannot be combined with `--output`. The CLI validates the replacement before renaming the original to a versioned backup and installing the new artifact at the original location. For a Lockbox, validation includes reopening it, checking physical ownership, and comparing logical records and file bytes against the migration artifact.

For example, replacing `secrets.lbox` from archive format version 1 retains a backup similar to:

```
secrets.lbox.v1.pre-migration
```

Do not delete the backup until the replacement has been opened and checked. The backup is also useful if another application still needs the old file.

Without `--replace`, `--output` is required. Existing output paths are not overwritten.

### Older formats and historical exporters

The current lockbox and vault APIs intentionally read only their current native formats. When the CLI encounters an older format, the direct migration command automatically:

1. detects the source format version;
2. installs the exact historical exporter registered for that version from crates.io, if it is not already cached;
3. exports the old native records to an encrypted streaming migration artifact;
4. upgrades the migration schema one step at a time; and
5. imports and validates a new current-format vault or archive.

The current destination is Lockbox container v4. The CLI selects a historical reader for the source and imports its committed logical records directly into the current container; it does not rewrite the source through every intermediate native format. Migration artifact schemas may still be upgraded in steps.

The v4 implementation adds `revault-migrate-archive-v3` for v2/v3 archives and `revault-migrate-vault-v3` for structure-v3 Vaults in v3 containers, alongside the older registered exporters. The `v3` names describe their historical input reader, not the destination format. These helpers use isolated working copies so historical recovery cannot alter the original. They are part of the development branch and must be published with the v4 release before automatic installation can work.

The first migration may therefore require network access and a working Cargo installation. The exporter is cached under the user cache directory and is checked for the expected artifact type, native version, and migration schema before it is used.

If the machine cannot access crates.io, install the matching exporter by some other means and pass its executable path with the advanced `--exporter` option. The exporter must advertise support for the source format and migration schema; the CLI validates that handshake.

### Resuming an interrupted migration

Migration is resumable. The CLI stores an encrypted migration journal and temporary artifacts beside the source. If the process is interrupted, repeat the same command:

```console
lockbox doctor migrate lockbox secrets.lbox --output secrets-migrated.lbox
```

Completed export, upgrade, and import stages are verified and reused. Reusing an imported archive requires a full content comparison, not just a readable header. An incomplete stage is discarded and rebuilt. The CLI refuses to resume when the source path, source format version, or source contents no longer match the saved journal.

If the process stopped during `--replace`, run the same replacement command again. The CLI detects the interrupted replacement and completes the safe rename when the retained backup and validated output are available.

Do not manually remove `.revault-migration-*` directories while a migration is being resumed. After a successful migration, the CLI removes its temporary working directory.

### Manually controlling migration stages

The normal direct command is recommended. The lower-level export, upgrade, import, and verify commands are hidden from ordinary help because they are primarily useful for diagnostics, transferring an encrypted migration artifact between machines, or testing a migration step.

To view them:

```console
lockbox --verbose --help
lockbox doctor migrate vault --help
lockbox doctor migrate lockbox --help
```

The stage commands use encrypted migration artefacts and require an explicit migration artefact passphrase. This is intentional: a manually exported artefact may outlive the source Vault and may be transferred to another machine. For example, to verify an artefact without importing it:

```console
lockbox doctor migrate vault verify vault.migration
lockbox doctor migrate lockbox verify archive.migration
```

For a manually staged migration, keep the artefact files private and transfer the migration passphrase through a separate secure channel. Do not put Vault, Lockbox or migration passwords in command-line arguments, because command arguments may be visible to other processes.

### Troubleshooting

#### The CLI says the format version is unsupported

Run the matching direct command and provide a destination:

```console
lockbox doctor migrate vault --output ./vault-current
lockbox doctor migrate lockbox old-secrets.lbox --output ./old-secrets-current.lbox
```

If you want the original replaced after validation, use `--replace` instead.

#### The migration cannot open the vault

Check the Vault passphrase and whether the platform credential store is available. You can provide the passphrase explicitly for one invocation:

```console
LOCKBOX_VAULT_PASSWORD="$VAULT_PASSWORD" \
  lockbox doctor migrate vault --output ./vault-current
```

#### The migration cannot open the archive

Confirm that you migrated or restored the correct Vault and that all saved Profile keys were imported.

If the Vault does not hold a credential that can open the Lockbox and the Lockbox has password access, provide that password through `LOCKBOX_PASSWORD`:

```console
LOCKBOX_PASSWORD="$ARCHIVE_PASSWORD" \
  lockbox doctor migrate lockbox old-secrets.lbox --output ./old-secrets-current.lbox
```

#### Migration reports damaged source data

Migration must preserve all readable source content and stops when source
corruption prevents export. Recovery is a separate decision because it may omit
damaged entries. For a format-2 source, use the current CLI:

```console
lbx old-secrets.lbox doctor recover --dry-run
lbx old-secrets.lbox doctor recover --output old-secrets.recovered.lbox
```

The recovered copy uses format 3; no old CLI or second migration is needed.
Open the recovered copy and inspect its contents before replacing the damaged
original. See [Recover a damaged Lockbox](recovery.md) for credential requirements
and recovery limits.

#### The exporter cannot be installed

The current CLI needs the historical exporter for an old native format. Check network access to crates.io and that Cargo is installed. If installation is not possible, obtain the exact exporter binary through your deployment system and pass it with the advanced `--exporter <path>` option.

#### The destination already exists

Choose a new output path. Migration never overwrites an existing destination:

```console
lockbox doctor migrate lockbox secrets.lbox --output secrets-current-new.lbox
```

#### The source changed while migration was in progress

The saved source fingerprint no longer matches. Remove or rename the partial destination if necessary, decide which source copy is authoritative, and start a new migration from that unchanged source.

## Preparing for format 6

If you used the original format 6 development build, run `lbx doctor migrate all --replace` to upgrade the Vault and its known Lockboxes. For other archives, run `lbx doctor migrate lockbox secrets.lbox --replace`. reVault selects the cryptography automatically.

This upgrade preserves the content key and Contact grants. It wraps each password grant again with a fresh salt. Have the original credentials available. If a grant cannot be upgraded, reVault preserves the source. Keep the `.suite-<id>.pre-migration` backup secure because its original credentials still work.

Migration from format 5 generates a fresh 256-bit content key for each Lockbox. Format 6 wraps that key separately for each Contact using X25519 and ML-KEM-1024 together. SHA-512/256 derives the wrapping key. Signed Lockboxes require both an Ed25519 and an ML-DSA-87 signature. Encrypted payloads use ChaCha20-Poly1305. New password grants use Argon2id with a 128-bit salt, 128 MiB of memory and three iterations.

Keep the
source Vault, archive and owner credentials together until you have reopened
the new archive, verified its contents and tested each intended recipient.
An old contact public key cannot receive a newly wrapped format-6 content key.
Obtain each recipient's replacement public key through a trusted channel.

Run `lbx vault contact pending` to see which Contacts need access to which
Lockboxes. The local Vault keeps this list encrypted and includes it in Vault
backups. Import or exchange the Contact's new public key and verify its
fingerprint with its owner. Then run `lbx vault contact restore Alice`.
Review the Lockboxes and replacement fingerprint before confirming. To
restore access to one Lockbox, add `--lockbox a@accounts`.

An old Lockbox records enough information to open it with the matching
private key. The recipient's name lives in the Vault that recorded the
grant. A Lockbox shared from another Vault can therefore have recipients
your Vault cannot identify. Review those Lockboxes with their owner and
grant access to each intended Contact individually. Use
`lbx vault contact dismiss --unidentified --lockbox a@accounts` when that
review is complete. Use `lbx vault contact dismiss Alice` for a named
Contact who no longer needs access.

Pending also lists Lockboxes where migration removed password access. After adding the intended password grants or deciding to leave that access removed, run `lbx vault contact dismiss --passwords --lockbox a@accounts` to clear the reminder. The reminder contains only a count.

After upgrading every Lockbox that contains a particular password, token or
other credential, rotate it at the issuing service and update the migrated
Lockboxes. Anyone holding an older copy may still recover its contents.

The format-5 exporter is built from the source revision recorded by the
published `revault-api 0.6.2` crate. It exports an encrypted migration artifact
in a separate process. The original archive and previously distributed copies
retain their original cryptographic protection. Keep the original files until
the migrated Lockboxes have been reopened and the expected contents verified.
